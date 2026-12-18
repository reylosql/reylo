select o.id, json_arrayagg(h.cost) filter (where h.id is not null) as costs from owners o left join holdings h on h.owner_id = o.id group by o.id
