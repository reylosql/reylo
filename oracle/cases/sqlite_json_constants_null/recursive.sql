with recursive chain (n, doc) as (select 1, json_object('n', null) union all select n + 1, json_object('n', n) from chain where n < 3) select doc from chain
