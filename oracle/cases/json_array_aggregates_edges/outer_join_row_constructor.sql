select o.id, jsonb_agg_strict(row(h.id, h.tag)) as rows, json_arrayagg(row(h.id, h.tag) null on null) as with_nulls from owners o left join holdings h on h.owner_id = o.id group by o.id
