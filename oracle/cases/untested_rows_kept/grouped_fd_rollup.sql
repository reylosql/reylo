select lower(e.a) as l, count(*) as c from other e where e.a is not null group by e.a, rollup (e.id)
