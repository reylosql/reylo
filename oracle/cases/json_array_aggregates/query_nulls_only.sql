select json_array(select i.qty from items i where i.qty is null) as quantities
