with all_kinds as (select jsonb_build_object('kind', 'card') as doc from payment union all select jsonb_build_object('kind', 'bank') from payment) select doc from all_kinds
