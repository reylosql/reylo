select json_arrayagg(json_array(select unnest(array[i.tag, i.bucket]))) as tags from items i
