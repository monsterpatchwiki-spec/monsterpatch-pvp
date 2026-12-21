"""Sim results -> web/ai_teams.json, the SIM TEAM pool of practice vs AI (and half of RANDOM TEAM).

usage: python tools/export_ai_teams.py <rust_sim folder of a finished run> <run tag without the first _> "<short note>" [teams per mode]
e.g.   python tools/export_ai_teams.py ../extreme_run/noon_v830/rust_sim noon30 "noon sim, game v0.830"

unrestricted = the main 4v4 season, restricted = the season without legendaries; each is its best
finalists by average win rate in the finalists' round robin.
"""
import json, os, sys

LEGENDS = {'Raivern', 'Wrathalisk', 'Lycana'}
HERE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def ranked(season):
    """the finalists' teams, best first (the file itself is not in rank order)"""
    fin = season['finalists']
    tot, n = [0.0] * len(fin), [0] * len(fin)
    for i, j, wr in season['h2h']:
        tot[i] += wr; n[i] += 1
        tot[j] += 1 - wr; n[j] += 1
    by = {tuple(sorted(t[0])): t[5] for t in season['teams']}
    order = sorted(range(len(fin)), key=lambda i: -tot[i] / max(n[i], 1))
    return [by[tuple(sorted(fin[i]))] for i in order]


def check(team, entries, data):
    """every build must be legal for the PvP server's data"""
    for key, slot, b in team:
        rows = entries[key]['growth']['rows']
        for r in rows:
            opts = r['options'] + ([r['secret']] if r.get('secret') else [])
            assert b['picks'][str(r['level'])] in opts, (key, r['level'], b['picks'][str(r['level'])])
        learned = {entries[key]['growth']['startingMove']} | {b['picks'][str(r['level'])] for r in rows if r['kind'] == 'move'}
        assert len(set(b['moves'])) == 4 and set(b['moves']) <= learned, (key, b['moves'])
        assert b['item'] in data['items'], b['item']
    assert sorted(s for _, s, _ in team) == [1, 2, 3, 4]


def main():
    folder, tag, note = sys.argv[1:4]
    n = int(sys.argv[4]) if len(sys.argv) > 4 else 100
    data = json.load(open(os.path.join(HERE, 'data', 'game_data.json'), encoding='utf8'))
    entries = {e['key']: e for e in data['entries']}
    out = {'_about': f'SIM TEAM pool, best first: the top {n} 4v4 finalists per mode of the {note}'}
    for mode, season in (('restricted', 'season_4v4_nolegend'), ('unrestricted', 'season_4v4')):
        teams = ranked(json.load(open(os.path.join(folder, 'checkpoints', f'{season}_{tag}.json'), encoding='utf8')))[:n]
        for t in teams:
            check(t, entries, data)
            if mode == 'restricted':
                assert not any(k.replace(' (Sparkly)', '') in LEGENDS for k, _, _ in t), t
        out[mode] = [[{'key': k, 'slot': s, 'item': b['item'], 'vibe': b['vibe'], 'start': b['start_passive'], 'picks': b['picks'], 'moves': b['moves']}
                      for k, s, b in t] for t in teams]
        print(mode, len(teams), 'teams, best:', ' + '.join(m['key'] for m in out[mode][0]))
    json.dump(out, open(os.path.join(HERE, 'web', 'ai_teams.json'), 'w', encoding='utf8'), separators=(',', ':'))


if __name__ == '__main__':
    main()
