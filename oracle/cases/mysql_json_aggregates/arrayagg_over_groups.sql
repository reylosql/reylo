select json_arrayagg(sum(qty)) over () as o from sales group by store
