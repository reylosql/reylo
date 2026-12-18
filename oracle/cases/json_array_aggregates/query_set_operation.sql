select json_array(select i.note from items i union all select o.name from owners o) as names
