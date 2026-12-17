select json_array(coalesce(bits, bits), bits) as doc from entries
