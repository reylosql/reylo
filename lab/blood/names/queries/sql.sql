select id as "type", fn as std, "two words" as decimal from "type" where id = any(:sql) order by id
