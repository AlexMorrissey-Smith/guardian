import Foundation

var total = 0
for argument in CommandLine.arguments {
	total += argument.count
}
print(total)
