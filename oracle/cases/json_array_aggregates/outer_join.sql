select o.id, json_arrayagg(h.cost order by h.id) as costs, jsonb_agg_strict(h.tag) as tags from owners o left join holdings h on h.owner_id = o.id group by o.id
