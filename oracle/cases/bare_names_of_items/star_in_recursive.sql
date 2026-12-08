with recursive r(n, m, i) as (select 1, 1, 1 union all select x.m, null::int, x.i2 + 1 from (select r.n, r.n as n2, r.i as i2, * from r, (select 0 as k) s where r.i < 4) x) select n, m, i from r
