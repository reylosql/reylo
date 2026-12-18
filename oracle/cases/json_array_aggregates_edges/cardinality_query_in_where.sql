select o.id from owners o where json_array(select h.id from holdings h where h.owner_id = o.id) is not null
