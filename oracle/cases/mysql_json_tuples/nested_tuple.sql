select json_array(id, json_array(tag, json_array(price, quantity))) as doc from entries
