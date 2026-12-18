select json_array(select s.* from solo s order by s.v) as vs
