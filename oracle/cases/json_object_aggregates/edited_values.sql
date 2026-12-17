select jsonb_object_agg(id, to_jsonb(i) - 'doc') as m, json_object_agg(tag, to_jsonb(i) || jsonb_build_object('n', 1)) as merged from items i
