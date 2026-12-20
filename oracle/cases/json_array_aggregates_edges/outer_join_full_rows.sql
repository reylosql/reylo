select json_arrayagg(o) as owners, jsonb_agg_strict(h) as holdings from owners o full join holdings h on h.owner_id = o.id
