select jsonb_agg_strict(i.qty) over () as qs, json_arrayagg(i.note) over () as notes from items i
