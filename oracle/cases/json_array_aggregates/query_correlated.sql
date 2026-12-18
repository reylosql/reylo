select o.id, json_array(select h.cost from holdings h where h.owner_id = o.id order by h.id) as costs from owners o
