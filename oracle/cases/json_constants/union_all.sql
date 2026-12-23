select jsonb_build_object('kind', 'card', 'id', id) as doc from payment union all select jsonb_build_object('kind', 'bank', 'id', id) from payment
