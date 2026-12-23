with all_kinds as (select json_object('kind', 'card') as doc from payment union all select json_object('kind', 'bank') from payment) select doc from all_kinds
