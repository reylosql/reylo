select json_array(select i.cost from items i order by i.id) as costs
