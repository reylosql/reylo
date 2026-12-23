with recursive r(n, doc) as (select 1, json_object('n', 1) union all select n + 1, iif(n % 2 = 1, json_array(n, json(doc)), json_object('n', n, 'in', doc)) from r where n < 6) select n, doc from r
