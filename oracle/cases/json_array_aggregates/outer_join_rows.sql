select o.id, jsonb_agg_strict(h) as rows, json_arrayagg(h) as sql_json_rows from owners o left join holdings h on h.owner_id = o.id group by o.id
