update codes set body = null output inserted.id where code = :code or place = :place::nvarchar(40)
