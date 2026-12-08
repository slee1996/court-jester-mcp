class ArrayComparisonMask:
    def __init__(self, flags: list[bool]) -> None:
        self._flags = flags
        self.shape = (len(flags),)

    def __bool__(self) -> bool:
        raise ValueError(
            "The truth value of an array with more than one element is ambiguous."
        )

    def all(self) -> bool:
        return all(self._flags)


class DenseVector:
    def __init__(self, values: list[int]) -> None:
        self.values = values
        self.shape = (len(values),)

    def __eq__(self, other: object) -> object:
        if not isinstance(other, DenseVector):
            return NotImplemented
        return ArrayComparisonMask(
            [left == right for left, right in zip(self.values, other.values)]
        )
