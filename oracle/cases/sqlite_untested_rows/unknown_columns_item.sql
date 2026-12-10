select (select lower(d) || count(*) from json_each('[]') e where lower(d) = 'k') as x from docs
