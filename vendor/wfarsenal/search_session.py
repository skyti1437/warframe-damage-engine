"""Request-local search accounting; never shared across combat contexts."""
from collections import OrderedDict
from contextlib import contextmanager
from contextvars import ContextVar
import threading
from functools import wraps
import hashlib
import math
import os
import pickle
import time
from dataclasses import replace
from collections.abc import Mapping

SESSION = ContextVar('riven_search_session', default=None)
# A live request (the build page re-solves on every edit) that a newer one
# from the same page has replaced: the HTTP layer sets this predicate, and the
# search stops at its next heartbeat instead of finishing for nobody.
CANCEL = ContextVar('search_cancel', default=None)


class SearchCancelled(BaseException):
    """A newer request superseded this one.

    A BaseException, like asyncio's CancelledError, so the engine's
    ``except Exception`` fallbacks cannot swallow it and carry on.
    """


class BudgetExhausted(BaseException):
    """Unwind work even through optional-scoring Exception fallbacks."""


PROFILE_LIMITS = {"ultra": (35, 20_000), "fast": (45, 50_000),
                  "standard": (90, 150_000), "deep": (240, 400_000)}
CURRENT_BUDGET = ContextVar("compute_budget", default=None)


class ComputeBudget:
    def __init__(self, request, *, offline=False):
        profile = str(request.get("profile") or "standard").strip().casefold()
        seconds, self.quota = PROFILE_LIMITS.get(profile, PROFILE_LIMITS["standard"])
        if "_searchBudgetSeconds" in request:
            hint = request["_searchBudgetSeconds"]
            if type(hint) not in (float, int) or not 0 < hint < math.inf:
                raise ValueError("_searchBudgetSeconds must be a finite positive number")
            seconds = min(seconds, hint)
        self.start = time.monotonic()
        self.seconds = seconds
        self.deadline = self.start + seconds
        self._evaluations = 0
        self.shared = None
        self.pool = None
        self.lock = threading.Lock()
        if offline:
            self.deadline = math.inf
            self.seconds = None
            self.quota = math.inf

    @property
    def evaluations(self):
        return self.shared[0] if self.shared is not None else self._evaluations

    def check(self, cost=0):
        if time.monotonic() >= self.deadline:
            raise BudgetExhausted("compute deadline reached")
        # All processes share the counter and cancellation flag. A score is
        # reserved before it starts, including work discarded by its caller.
        with self.lock:
            if self.shared is not None:
                if self.shared[1]:
                    raise SearchCancelled()
                if cost:
                    with self.shared.get_lock():
                        if cost > self.quota - self.shared[0]:
                            raise BudgetExhausted("evaluation quota reached")
                        self.shared[0] += cost
            elif cost:
                if cost > self.quota - self._evaluations:
                    raise BudgetExhausted("evaluation quota reached")
                self._evaluations += cost

    def worker_pool(self):
        from .parallel import BudgetWorkerPool
        with self.lock:
            if self.pool is None:
                self.pool = BudgetWorkerPool(self)
            return self.pool

    def close(self):
        if self.pool is not None:
            self.shared[1] = 1
            self.pool.close()


@contextmanager
def compute_scope(request, *, offline_bake=False, offline_benchmark=False):
    budget = CURRENT_BUDGET.get()
    if budget is not None:
        yield budget
        return
    budget = ComputeBudget(request, offline=offline_bake or
                           (offline_benchmark and os.environ.get("WF_SEARCH_NO_DEADLINE") == "1"))
    with activate_budget(budget):
        yield budget


@contextmanager
def activate_budget(budget):
    token = CURRENT_BUDGET.set(budget)
    try:
        yield budget
    finally:
        try:
            budget.close()
        finally:
            CURRENT_BUDGET.reset(token)


def check_cancelled(cost=0):
    budget = CURRENT_BUDGET.get()
    if budget is not None:
        budget.check(cost)
    cancelled = CANCEL.get()
    if cancelled is not None and cancelled():
        raise SearchCancelled()


# An offline worker can drain sampled native inputs at existing progress beats.
BAKE_PROGRESS = ContextVar('bake_progress', default=None)


def session_request(fn):
    @wraps(fn)
    def run(*args, **kwargs):
        request = args[1] if len(args) > 1 else kwargs['request']
        if not isinstance(request, Mapping):
            return fn(*args, **kwargs)  # Preserve the engine's input error.
        if SESSION.get() is not None:
            return fn(*args, **kwargs)
        with compute_scope(request) as budget:
            profile = str(request.get('profile') or 'standard').strip().casefold()
            baking = bool(request.get('_bakeStaticsOnly'))
            state = dict(start=budget.start, deadline=budget.deadline,
                         phaseSeconds={'fast':8.,'standard':15.,'deep':45.,'ultra':5.}.get(profile,15.),
                         stage='baseline', hook=kwargs.get('progress_hook') or BAKE_PROGRESS.get(),
                         evaluations=0, memoHits=0, memo=OrderedDict(), searches=OrderedDict(),
                         limited=0, lastBeat=0.)
            token = SESSION.set(state)
            try:
                try:
                    result = fn(*args, **kwargs)
                    budget.check()
                except BudgetExhausted:
                    if 'partial' not in state:
                        raise
                    result = state['partial']()
                    state['limited'] += 1
                result['searchWork'] = {
                    'evaluations': budget.evaluations, 'memoHits': state['memoHits'],
                    'limited': state['limited'], 'negative': dict(state.get('negativeWork') or {}),
                    'elapsedSeconds': time.monotonic() - budget.start, 'budgetSeconds': budget.seconds,
                    'status': 'heuristic-budget-limited' if state['limited'] else 'heuristic-best-found',
                }
                if not baking:
                    result['searchStatus']['work'] = result['searchWork']
                    if state['limited']:
                        result['searchStatus']['status'] = 'heuristic-budget-limited'
                        result['skipped'].append('搜索达到计算预算，返回已找到的合法配装')
                return result
            finally:
                SESSION.reset(token)

    return run


def heartbeat(count=0):
    check_cancelled(count)
    state = SESSION.get()
    if state is None:
        return
    state['evaluations'] = CURRENT_BUDGET.get().evaluations
    now = time.monotonic()
    if state['hook'] and now - state['lastBeat'] > 1.:
        state['lastBeat'] = now
        try:
            state['hook'](f"{state['stage']}|{state['evaluations']}")
        except Exception:
            pass  # Progress reporting is never part of numerical evaluation.


_MISSING = object()


def memoized_search(fn):
    @wraps(fn)
    def run(*args, **kwargs):
        state = SESSION.get()
        if state is None:
            return fn(*args, **kwargs)
        wire_kwargs = dict(kwargs)
        scenario = wire_kwargs.get('scenario')
        if scenario is not None:
            wire_kwargs['scenario'] = replace(scenario, conditional_stacks=dict(scenario.conditional_stacks))
        try:
            key = hashlib.sha256(pickle.dumps((args, wire_kwargs), protocol=5)).digest()
        except (TypeError, pickle.PicklingError):
            return fn(*args, **kwargs)
        memo = state['searches']
        hit = memo.get(key, _MISSING)
        if hit is not _MISSING:
            state['memoHits'] += 1
            return hit
        result = fn(*args, **kwargs)
        memo[key] = result
        while len(memo) > 256:
            try:
                memo.popitem(last=False)
            except KeyError:
                break
        return result
    return run


def phase_deadline(phase_seconds=None):
    state = SESSION.get()
    if state is None or not math.isfinite(state['deadline']):
        return float('inf')
    allowance = state['phaseSeconds'] if phase_seconds is None else phase_seconds
    return min(state['deadline'], time.monotonic() + allowance)


def expired(deadline):
    if time.monotonic() < deadline:
        return False
    state = SESSION.get()
    if state is not None:
        state['limited'] += 1
    return True
