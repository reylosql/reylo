with c as (select id, doc['pair'][-1] as p, raw #> '{a,b}' as ab, doc['e'] as e from docs) select p, p -> 0 as p0, ab -> 'c' as abc, ab #>> '{d}' as abd, e -> -1 as elast, e[0] as e0 from c
