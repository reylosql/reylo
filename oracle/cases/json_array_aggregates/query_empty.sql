select json_array(select i.cost from items i where false) as costs, array_to_json(array(select i.cost from items i where false)) as array_costs
