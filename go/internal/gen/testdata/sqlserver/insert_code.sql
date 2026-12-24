insert into codes (code, tag, place, body, born, at, minute, hash, blob)
output inserted.id
values (:code, :tag, :place, :body, :born, :at, :minute, :hash, :blob)
