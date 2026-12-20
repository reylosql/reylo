select json_array(select f.* from unnest(array[1, null, 3]) f) as ns
