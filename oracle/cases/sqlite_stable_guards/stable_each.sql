select json_group_array(j.value) as doc from json_each('[1, null, 2]') j where j.value is not null
