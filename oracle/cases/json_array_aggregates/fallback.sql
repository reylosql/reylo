select coalesce(json_arrayagg(e.cost), '[]') as costs, coalesce(jsonb_agg_strict(e.note), '[]'::jsonb) as notes from empty_items e
