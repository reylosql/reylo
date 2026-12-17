with recursive r(n, a, b) as (select 1, 1, case when random() < 0 then 1 end union all select n + 1, b, a from r where n < 5) select json_group_array(r.a) as doc from r where r.a is not null
