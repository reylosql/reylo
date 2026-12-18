select json_array(select i.cost from items i order by i.id limit 2 offset 1) as costs
