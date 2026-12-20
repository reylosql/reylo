select json_objectagg('n' : count(*)) over () as counts from items
