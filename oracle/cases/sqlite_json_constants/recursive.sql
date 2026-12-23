with recursive steps (n, doc) as (select 1, json_object('step', 'first', 'n', 1) union all select n + 1, json_object('step', 'next', 'n', n) from steps where n < 4) select n, doc from steps
