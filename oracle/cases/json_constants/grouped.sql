select kind, jsonb_build_object('kind', 'total', 'n', count(*)) as doc from payment group by kind
