with n as (select count(*) as n from chats) select x.n from (select n from n where n > 0) x
