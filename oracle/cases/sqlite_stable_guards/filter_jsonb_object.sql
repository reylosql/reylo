select json(jsonb_group_object(cast(id as text), v) filter (where v between 1 and 3)) as doc from bb
