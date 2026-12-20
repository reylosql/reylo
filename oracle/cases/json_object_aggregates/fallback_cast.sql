select coalesce(jsonb_object_agg(tag, cost), '{}'::jsonb) as totals, coalesce(json_object_agg(tag, note), '{}'::json) as notes from empty_items
