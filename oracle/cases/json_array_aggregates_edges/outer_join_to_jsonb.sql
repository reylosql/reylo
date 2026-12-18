select o.id, json_arrayagg(to_jsonb(h)) as rows, jsonb_agg_strict(jsonb_build_object('h', h)) as wrapped from owners o left join holdings h on h.owner_id = o.id group by o.id
