with recursive r(n, x) as (select 1, case when random() < 0 then 1 end union all select n + 1, x from r where n < 5) select json_group_array(r.x) as doc from r where r.x is not null
