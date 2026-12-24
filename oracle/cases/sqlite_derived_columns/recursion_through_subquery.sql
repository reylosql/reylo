with recursive r(k, x0, x1) as (select 0, 1, 1 union all select k + 1, null, (select d.v from (select r.x0 as v) d) from r where k < 5) select * from r
