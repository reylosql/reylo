select id from tokens where guid = convert(uniqueidentifier, cast(:id as varbinary(16)))
