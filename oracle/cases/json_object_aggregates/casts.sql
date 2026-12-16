select jsonb_object_agg(tag, cost)::json as as_json, json_object_agg(tag, cost)::jsonb as as_jsonb from items
