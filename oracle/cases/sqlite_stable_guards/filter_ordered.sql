select json_group_array(v order by id desc) filter (where v is not null) as doc from bb
