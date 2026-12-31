insert into codes (code, tag, place, body, born, at, minute, hash, blob)
output inserted.id
values (:code, :tag, :place::nullable(nvarchar(40)), :body, :born, :at, :minute, :hash, :blob)
