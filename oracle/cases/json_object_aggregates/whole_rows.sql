select jsonb_object_agg(i.id, to_jsonb(i)) as rows, json_object_agg(i.id, i.*) as stars from items i
