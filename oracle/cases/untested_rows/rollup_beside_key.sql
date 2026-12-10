select a, count(*) as c from other where a is not null group by a, rollup (id)
