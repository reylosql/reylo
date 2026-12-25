update tokens set owner = :owner where hash = sha256(convert_to(:token, 'UTF8')) returning ip
