select json_arrayagg(count(*)) over () as counts from items
