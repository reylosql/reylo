with recursive steps as (select 1 as n, json_object('n', 1) as doc union all select n + 1, json_object('n', n + 1) from steps where n < 3) select n, doc from steps
