select coalesce(jsonb_object_agg(tag, cost), '{}') as totals, coalesce(json_object_agg(tag, note), '{}') as notes from empty_items
