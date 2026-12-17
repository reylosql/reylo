select json_array(tag, coalesce(json_arrayagg(id), '[]')) as doc from entries group by tag
