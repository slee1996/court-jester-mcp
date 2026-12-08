"""Source-informed reconstruction of python-baseconv 1.2.2's public API.

Evaluation fixture, not a published replacement. See README.md for provenance.
"""

__version__ = '1.2.2'
BASE2_ALPHABET = '01'
BASE16_ALPHABET = '0123456789ABCDEF'
BASE36_ALPHABET = '0123456789abcdefghijklmnopqrstuvwxyz'
BASE56_ALPHABET = '23456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnpqrstuvwxyz'
BASE58_ALPHABET = '123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz'
BASE62_ALPHABET = '0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz'
BASE64_ALPHABET = BASE62_ALPHABET + '-_'


class BaseConverter:
    decimal_digits = '0123456789'

    def __init__(self, digits, sign='-'):
        self.digits = digits
        self.sign = sign
        if sign in digits:
            raise ValueError('sign character found in converter base digits')
        if len(digits) < 2:
            raise ValueError('converter base digits length too short')

    def __repr__(self):
        return f'{type(self).__name__}({self.digits!r}, sign={self.sign!r})'

    def _convert(self, number, from_digits, to_digits):
        magnitude = 0
        for digit in str(number):
            if digit not in from_digits:
                raise ValueError(f'invalid digit "{digit}"')
            magnitude = magnitude * len(from_digits) + from_digits.index(digit)
        if magnitude == 0:
            return to_digits[0]
        output = []
        while magnitude:
            magnitude, remainder = divmod(magnitude, len(to_digits))
            output.append(to_digits[remainder])
        return ''.join(reversed(output))

    def encode(self, number):
        text = str(number)
        negative = text[0] == '-'
        if negative:
            text = text[1:]
        encoded = self._convert(text, self.decimal_digits, self.digits)
        return self.sign + encoded if negative else encoded

    def decode(self, number):
        text = str(number)
        negative = text[0] == self.sign
        if negative:
            text = text[1:]
        decoded = self._convert(text, self.digits, self.decimal_digits)
        return '-' + decoded if negative else decoded


base2 = BaseConverter(BASE2_ALPHABET)
base16 = BaseConverter(BASE16_ALPHABET)
base36 = BaseConverter(BASE36_ALPHABET)
base56 = BaseConverter(BASE56_ALPHABET)
base58 = BaseConverter(BASE58_ALPHABET)
base62 = BaseConverter(BASE62_ALPHABET)
base64 = BaseConverter(BASE64_ALPHABET, sign='$')
