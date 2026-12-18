select o.id, jsonb_agg_strict(s) as rows, json_arrayagg(s) as sql_json_rows from owners o left join (select h.id, h.owner_id, h.tag from holdings h) s on s.owner_id = o.id group by o.id
