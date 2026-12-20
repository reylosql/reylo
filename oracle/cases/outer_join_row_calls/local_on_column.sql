select label from payments p join customers c on label is not null cross join (values (1)) x(i)
