with recursive n as (select 1 as v union all select v + 1 from n where v < 2) select a.x, n.v from before_i() a, n
