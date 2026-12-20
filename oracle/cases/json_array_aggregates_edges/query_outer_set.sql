select json_arrayagg(i.id) as ids, unnest(array[1, 2]) as n from items i
