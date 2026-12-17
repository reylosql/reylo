select p.format, (select s.count from (values (1)) s(count)) as n from payments p where p.format is not null
