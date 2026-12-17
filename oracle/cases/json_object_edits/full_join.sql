select (to_jsonb(a) - 'doc') || (to_jsonb(e) - 'id') as doc from amounts a full join extras e on e.amount_id = a.id
