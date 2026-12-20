select o.id, json_objectagg(coalesce(h.tag, 'none'), h.cost) as costs from owners o left join holdings h on h.owner_id = o.id group by o.id
