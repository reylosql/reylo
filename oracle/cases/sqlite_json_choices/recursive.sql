with recursive r(n, doc) as (select 1, json_object('seed', 1) union all select n + 1, case when n % 2 = 1 then json_array(n) else json_object('n', n, 'half', n / 2.0) end from r where n < 6)
select n, doc from r
