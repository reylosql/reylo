with recursive r(x) as (select v from bb union all select x - 1 from r where x > 0) select json_group_array(r.x) as doc from r where r.x is not null
