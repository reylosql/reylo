with customers as (select c.id from dbo.customers c cross join (values (1), (2)) v (n)) select id from "customers" where id = :id
