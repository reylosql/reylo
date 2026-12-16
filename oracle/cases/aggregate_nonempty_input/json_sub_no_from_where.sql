select json_build_object('one', (select sum(1) where :keep::bool)) as j
