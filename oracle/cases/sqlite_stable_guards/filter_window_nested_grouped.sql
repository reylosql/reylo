select json_group_object('all', json(json_group_array(v))) filter (where v > 0) over (partition by g) as doc from bb group by g
