select coalesce(json_array(id, price), json_array()) as doc, ifnull(json_array(tag), json_array(1)) as other from entries
