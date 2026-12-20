select json_arrayagg(json_array(select h.cost from holdings h where h.owner_id = o.id)) as costs from owners o
