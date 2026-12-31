insert into orders :rows::rows(id int not null, details json not null) on duplicate key update details = `rows`.`details`
