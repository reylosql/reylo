select json_arrayagg(i.qty absent on null returning json) as quantities from items i
