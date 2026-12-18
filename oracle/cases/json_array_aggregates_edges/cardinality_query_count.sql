select json_array(select count(*) from holdings h) as counts from owners o
