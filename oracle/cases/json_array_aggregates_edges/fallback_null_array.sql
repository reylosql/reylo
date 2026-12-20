select coalesce(json_arrayagg(e.qty), '[null]') as qs, coalesce(jsonb_agg_strict(e.note), '[null]'::jsonb) as notes from empty_items e
