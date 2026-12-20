select json_arrayagg(id) filter (where ok) over () as ids from items
