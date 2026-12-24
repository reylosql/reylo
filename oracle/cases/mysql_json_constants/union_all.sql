select json_object('kind', 'card', 'id', id) as doc from payment union all select json_object('kind', 'bank', 'id', id) from payment
