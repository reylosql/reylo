with i as (insert into dropped (v) values ('x') returning v) select (select v from i) as r
