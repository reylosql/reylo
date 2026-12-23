with recursive s (n, a, b) as (select 1, json_object('k', 'a'), json_object('k', 'b') union all select n + 1, b, json_object('k', 'c') from s where n < 5) select a, b from s
