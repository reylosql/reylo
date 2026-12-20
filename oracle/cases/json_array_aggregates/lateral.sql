select o.id, l.costs from owners o left join lateral (select json_arrayagg(h.cost) as costs from holdings h where h.owner_id = o.id) l on true
