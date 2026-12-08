select k from tk where (k, z) = (values (cast('1' as text), 1) union all values (cast(1 as integer), 1))
