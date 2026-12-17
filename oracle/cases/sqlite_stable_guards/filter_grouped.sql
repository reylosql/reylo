select g, json_group_array(v) filter (where v > 0) as doc from bb group by g
