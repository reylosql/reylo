select r.id, r.tag, r.pad, r.note, r.data, r.hash
from :tagged::rows(id int not null, tag varchar(4) not null, pad char(4), note tinytext, data varbinary(2), hash binary(2)) r
order by r.id
