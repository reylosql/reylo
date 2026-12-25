select id from tokens where raw = convert(varbinary(16), cast(:raw as varchar(34)), 2)
