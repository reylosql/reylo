with w as (select * from g where b is not null group by id, rollup (b)) select w.b from w
