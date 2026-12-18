select o.id, json_arrayagg(json_array(select h.tag from holdings h where h.owner_id = o.id)) as tags from owners o group by o.id
