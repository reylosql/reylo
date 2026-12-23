with recursive s (n, a) as (select 1, json_object('k', 'a') union all select n + 1, json_object('k', 'longer') from s where n < 4) select n, a, json_object('in', a, 'k', 'z') as doc from s
