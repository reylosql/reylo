select id from tokens where guid = try_convert(uniqueidentifier, cast(:id as varchar(36)))
