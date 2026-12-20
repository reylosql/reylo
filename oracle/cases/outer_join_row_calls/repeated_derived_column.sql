select p.label from (select label from payments) p where p.label is not null
