with recursive s (n, a, b, c) as (select 1, json_object('k', 'a'), json_object('k', 'b'), json_object('k', 'c') union all select n + 1, c, a, b from s where n < 6) select a, b, c from s
