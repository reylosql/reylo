select json_arrayagg(i.qty) as qs, jsonb_agg_strict(i.note) as notes from items i having count(*) filter (where i.qty is null) > 0
