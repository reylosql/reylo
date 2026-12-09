select * from g where b is not null group by id, rollup (b)
