select jsonb_object_agg(tag, $1::int) as marks from items
