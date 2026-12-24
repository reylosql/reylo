with n as (select count(*) as n from chats), m as (select n + 1 as m from n) select m from m
