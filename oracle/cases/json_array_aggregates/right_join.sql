select h.tag, json_arrayagg(o.name) as names from owners o right join holdings h on h.owner_id = o.id group by h.tag
