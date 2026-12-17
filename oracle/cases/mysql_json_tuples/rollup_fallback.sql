select coalesce(json_array(tag), json_array()) as doc from entries group by tag with rollup
