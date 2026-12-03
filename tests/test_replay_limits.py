import math
from unittest.mock import patch

import pytest

import app
from wfarsenal import combat_replay as replay
from wfarsenal.damage import MAX_ENERGY_SPEND_PER_SECOND, Scenario
from wfarsenal.simulator import ReplayLimitError

BRONCO = "/Lotus/Weapons/Tenno/Pistol/BroncoPrime"


def plans(rate, thresholds=(1,), *, window=1, step=.25, sample=False, state=None):
    return replay._periodic_sources(
        {"energySpendPerSecond": rate, "projectileState": state or {}},
        [{"energyThreshold": t} for t in thresholds], window, step, sample)


def test_rate_and_checked_arithmetic():
    assert MAX_ENERGY_SPEND_PER_SECOND == 1000
    assert plans(0) == plans(math.ulp(0.0)) == plans(1, window=0) == []
    assert plans(1000)[0].count == 1000
    for value in (1000.000001, math.inf, math.nan, -1, True, 10**400):
        with pytest.raises((TypeError, ValueError)):
            Scenario(combat_state={"energySpendPerSecond": value})
        with pytest.raises((TypeError, ValueError)):
            plans(value)
    for threshold in (math.inf, math.nan, 0, -1, math.ulp(0.0)):
        with pytest.raises(ValueError):
            plans(1000, (threshold,))
    for window in (-1, math.inf, math.nan):
        with pytest.raises(ValueError):
            plans(1, window=window)


def test_all_sources_share_one_limit():
    assert replay.MAX_SCHEDULED_PERIODIC_EVENTS == 16384
    state = {"abilityUseAt": 0, "abilityUseInterval": 1}
    # Two actor signals, two samples and two energy sources on the endpoint.
    assert sum(p.count for p in plans(1, (1/8192, 1/8188), step=.5, sample=True, state=state)) == 16384
    with pytest.raises(ReplayLimitError):
        plans(1, (1/8192, 1/8189), step=.5, sample=True, state=state)
    with pytest.raises(ReplayLimitError):
        plans(1, (1/16385,))


def test_over_limit_before_first_heap_insertion():
    # A core call bypassing the public scenario parser still enforces the cap.
    with patch.object(replay.heapq, "heappush", side_effect=AssertionError("premature heap insert")):
        with pytest.raises(ReplayLimitError):
            replay._reference_trajectory(None, {}, attacks_per_second=1, window_seconds=1,
                                         combat={"energySpendPerSecond": 1},
                                         trigger_sources=[{"energyThreshold": 1/16385}])


def test_frozen_energy_route_order_scores_and_heap_occupancy():
    request = {
        "weapon": BRONCO, "enemy": app._BENCHMARK_ENEMY_PATH, "windowSeconds": 2,
        "level": 170, "fireMode": 0, "incarnonChoices": {"tier2": "2-2", "tier3": "3-1", "tier4": "4-1"},
        "scenario": {"combatState": {"energySpendPerSecond": 100}},
    }
    insert, pop = replay.heapq.heappush, replay.heapq.heappop
    counts, endpoint = [], []

    def push(queue, item):
        insert(queue, item)
        for kind in ("energy-spent", "sample"):
            counts.append(sum(row[2] == kind for row in queue if len(row) == 5))

    def observe(queue):
        item = pop(queue)
        if len(item) == 5 and item[0] == 2 and item[2] in ("energy-spent", "sample"):
            endpoint.append(item[2])
        return item

    with patch.object(replay.heapq, "heappush", push), patch.object(replay.heapq, "heappop", observe):
        result = app.simulate_manual_payload(request)["benchmarkTimeline"]
    assert max(counts) == 1
    assert endpoint[-2:] == ["energy-spent", "sample"]
    assert result["shots"] == 4
    assert result["windowDps"] == 1024.5131029667336
    assert result["directWindow"] == 2038.2137722572693
    assert result["dotWindow"] == 10.812433676198046
    assert result["triggerSeries"][0]["series"] == [0, 1, 1, 2, 2, 3, 3, 4]


def test_coincident_sources_keep_original_insertion_order():
    weapon = app.optimizer.resolve_record(app.EXPORTS["weapons"], BRONCO, kind="weapon")
    stats = app.optimizer.apply_mods(weapon, [])
    target = app.MANUAL_ENEMIES_BY_PATH[app._BENCHMARK_ENEMY_PATH]
    sources = [dict(id=key, label=key, kind="on-energy-spent", energyThreshold=50)
               for key in ("one", "two")]
    pop = replay.heapq.heappop
    order = []

    def observe(heap):
        event = pop(heap)
        if event[0] == 1:
            kind = event[2]
            order.append((kind, event[3][0].payload if kind == "energy-spent" else None))
        return event

    with patch.object(replay.heapq, "heappop", observe):
        replay._reference_trajectory(
            stats, target, attacks_per_second=2, window_seconds=1, trigger_sources=sources,
            combat={"energySpendPerSecond": 100, "projectileState": {"abilityUseAt": 0, "abilityUseInterval": .5}},
        )
    assert order[:4] == [("actor-event", None), ("energy-spent", 0), ("energy-spent", 1), ("sample", None)]
    assert ("independent-dot", None) in order[4:]
